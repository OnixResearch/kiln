//! Member readiness classification from an admitted selected-work snapshot.

/// Native phases that must pass before implementation, in producer order.
pub const PLANNING_STAGES: [&str; 4] = ["artifact", "proposal", "design", "tasks"];

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum HoldReason {
    Unobserved,
    Unavailable,
    IncompleteEnumeration,
    PhaseBlocked,
    UnitBlocked,
    DependencyBlocked,
}

/// What the admitted snapshot says about selecting this member's work.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "readiness", rename_all = "snake_case")]
pub enum TypedReadiness {
    /// Every planning phase passes, the selected units are ready and their
    /// prerequisites are ready.
    Ready,
    /// No implementation remains; completion, sync or archive owners act.
    CompletionOnly,
    /// Never selectable; blockers keep the producer's stable identifiers.
    Held {
        reason: HoldReason,
        blockers: alloc::vec::Vec<alloc::string::String>,
    },
}

impl TypedReadiness {
    #[must_use]
    pub const fn selectable(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// Derive member readiness only from the admitted snapshot's native phase
/// readiness, stable blockers, unit states and dependency facts. An
/// unobserved, unavailable or incompletely enumerated snapshot is held.
// r[impl kiln.selected_work.stages]
#[must_use]
pub fn typed_readiness(
    observation: &super::super::pact::SelectedWorkObservation,
) -> TypedReadiness {
    let snapshot = match observation {
        super::super::pact::SelectedWorkObservation::NotObserved => {
            return TypedReadiness::Held {
                reason: HoldReason::Unobserved,
                blockers: alloc::vec::Vec::from(["selected_work.not_observed".into()]),
            };
        }
        super::super::pact::SelectedWorkObservation::Unavailable { reason, refusal } => {
            return TypedReadiness::Held {
                reason: HoldReason::Unavailable,
                blockers: alloc::vec::Vec::from([refusal
                    .clone()
                    .unwrap_or_else(|| reason.clone())]),
            };
        }
        super::super::pact::SelectedWorkObservation::Admitted { snapshot, .. } => snapshot,
    };
    if !snapshot.enumeration.complete {
        return TypedReadiness::Held {
            reason: HoldReason::IncompleteEnumeration,
            blockers: alloc::vec::Vec::from(["selected_work.enumeration_incomplete".into()]),
        };
    }
    let has_implementation = snapshot
        .remaining
        .iter()
        .any(|item| item.kind == super::super::model::RemainingKind::Implementation);
    if !has_implementation {
        return TypedReadiness::CompletionOnly;
    }
    let phase_blockers = collect_phase_blockers(snapshot);
    if !phase_blockers.is_empty() {
        return TypedReadiness::Held {
            reason: HoldReason::PhaseBlocked,
            blockers: phase_blockers,
        };
    }
    let selected: alloc::vec::Vec<&super::super::model::WorkUnitFact> = snapshot
        .units
        .iter()
        .filter(|unit| snapshot.selection.task.is_none() || unit.task == snapshot.selection.task)
        .collect();
    if let Some(blockers) = collect_unit_blockers(&selected) {
        return TypedReadiness::Held {
            reason: HoldReason::UnitBlocked,
            blockers,
        };
    }
    let dependency_blockers = collect_dependency_blockers(snapshot, &selected);
    if !dependency_blockers.is_empty() {
        return TypedReadiness::Held {
            reason: HoldReason::DependencyBlocked,
            blockers: dependency_blockers,
        };
    }
    TypedReadiness::Ready
}

fn collect_phase_blockers(
    snapshot: &super::super::model::AdmittedSelectedWork,
) -> alloc::vec::Vec<alloc::string::String> {
    let mut phase_blockers = alloc::vec::Vec::with_capacity(
        PLANNING_STAGES
            .len()
            .saturating_add(snapshot.readiness.blockers.len()),
    );
    for name in PLANNING_STAGES {
        let state = snapshot.stage(name).map(|stage| stage.state);
        if matches!(
            state,
            Some(
                super::super::model::StageState::Ready
                    | super::super::model::StageState::NotApplicable
            )
        ) {
            continue;
        }
        let stable: alloc::vec::Vec<alloc::string::String> = snapshot
            .readiness
            .blockers
            .iter()
            .filter(|blocker| blocker.stage == name)
            .map(|blocker| blocker.id.clone())
            .collect();
        if stable.is_empty() {
            let label = state.map_or("missing", |stage_state| match stage_state {
                super::super::model::StageState::Blocked => "blocked",
                super::super::model::StageState::Unavailable => "unavailable",
                super::super::model::StageState::Ready
                | super::super::model::StageState::NotApplicable => "ready",
            });
            phase_blockers.push(alloc::format!("selected_work.stage.{name}.{label}"));
        } else {
            phase_blockers.extend(stable);
        }
    }
    phase_blockers
}

fn collect_unit_blockers(
    selected: &[&super::super::model::WorkUnitFact],
) -> Option<alloc::vec::Vec<alloc::string::String>> {
    if selected
        .iter()
        .any(|unit| unit.state == super::super::model::UnitState::Ready)
    {
        return None;
    }
    let unit_blockers: alloc::vec::Vec<alloc::string::String> = selected
        .iter()
        .filter(|unit| {
            matches!(
                unit.state,
                super::super::model::UnitState::Blocked
                    | super::super::model::UnitState::Unavailable
            )
        })
        .map(|unit| {
            alloc::format!(
                "selected_work.unit.{}.{}",
                unit.task.as_deref().unwrap_or("change"),
                if unit.state == super::super::model::UnitState::Blocked {
                    "blocked"
                } else {
                    "unavailable"
                }
            )
        })
        .collect();
    if unit_blockers.is_empty() {
        Some(alloc::vec::Vec::from([
            "selected_work.unit.none_ready".into()
        ]))
    } else {
        Some(unit_blockers)
    }
}

fn collect_dependency_blockers(
    snapshot: &super::super::model::AdmittedSelectedWork,
    selected: &[&super::super::model::WorkUnitFact],
) -> alloc::vec::Vec<alloc::string::String> {
    let tasks: alloc::collections::BTreeSet<&str> = selected
        .iter()
        .filter_map(|unit| unit.task.as_deref())
        .collect();
    snapshot
        .dependencies
        .iter()
        .filter(|fact| {
            (tasks.contains(fact.task.as_str()) || fact.task == snapshot.selection.change)
                && fact.state != super::super::model::FactState::Ready
        })
        .map(|fact| {
            alloc::format!(
                "selected_work.dependency.{}.{}",
                fact.task,
                fact.prerequisite
            )
        })
        .collect()
}
