//! Exact owner-side planning for independent, already-admitted work units.
//! A plan never authorizes transport. It is re-derived before reservation.

mod partition;
#[cfg(test)]
mod tests;

pub use kiln_impl_core::fleet_move::{MAX_DESTINATION_BYTES, MoveRequest, queued_move_source};
pub use partition::{check_split_dependencies, plan_split, split_work, work_scopes};

pub const MAX_SPLIT_UNITS: usize = 16;
pub(super) const MIN_SPLIT_UNITS: usize = 2;
pub(super) const MAX_SPLIT_PATHS: usize = 16;
pub(super) const SPLIT_SCHEMA: &str = "kiln.fleet-placement-split.v1";
const MOVE_SCHEMA: &str = "kiln.fleet-placement-move.v1";

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveSubmit {
    pub plan: crate::types::ContentId,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub reservation: crate::types::EffectId,
    pub destination: alloc::string::String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovePlan {
    pub identity: crate::types::ContentId,
    pub request: MoveRequest,
    pub source: alloc::string::String,
    pub work: crate::types::ContentId,
    pub work_revision: u64,
    pub dispatch_plan: crate::types::ContentId,
    pub new_reservation: crate::types::EffectId,
}

// r[impl kiln.sdlc.queued_workload_move]
pub fn plan_move(
    request: &MoveRequest,
    source: alloc::string::String,
    attempt: &crate::implementation::ImplementationAttempt,
    replacement: &crate::implementation::DispatchReservation,
) -> crate::types::CoreResult<MovePlan> {
    let mut bytes = alloc::vec::Vec::new();
    for value in [
        MOVE_SCHEMA,
        request.attempt.as_str(),
        request.reservation.as_str(),
        &source,
        &request.destination,
        replacement.effect_id.as_str(),
    ] {
        crate::support::push_field(&mut bytes, value, "move.plan")?;
    }
    bytes.extend_from_slice(&request.fence.to_be_bytes());
    Ok(MovePlan {
        identity: crate::support::content_identity(&bytes)?,
        request: request.clone(),
        source,
        work: attempt.work_identity.clone(),
        work_revision: attempt.work_revision,
        dispatch_plan: replacement.plan.clone(),
        new_reservation: replacement.effect_id.clone(),
    })
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitUnit {
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub destination: alloc::string::String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitRequest {
    pub units: alloc::vec::Vec<SplitUnit>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitSubmit {
    pub plan: crate::types::ContentId,
    pub units: alloc::vec::Vec<SplitUnit>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedUnit {
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub destination: alloc::string::String,
    pub work: crate::types::ContentId,
    pub work_revision: u64,
    pub scopes: alloc::vec::Vec<crate::FleetScope>,
    pub dependencies: alloc::vec::Vec<crate::types::ContentId>,
    pub dispatch_plan: crate::types::ContentId,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitPlan {
    pub identity: crate::types::ContentId,
    pub units: alloc::vec::Vec<PlannedUnit>,
}

impl SplitPlan {
    /// Replay is scoped to the same ordered units, including fences and hosts.
    #[must_use]
    pub fn matches_units(&self, units: &[&SplitUnit]) -> bool {
        self.units.len() == units.len()
            && self.units.iter().zip(units).all(|(plan, unit)| {
                plan.attempt == unit.attempt
                    && plan.fence == unit.fence
                    && plan.destination == unit.destination
            })
    }
}

impl SplitRequest {
    /// Canonical request order; refuse duplicate attempts before consulting a provider.
    pub fn ordered(&self) -> crate::types::CoreResult<alloc::vec::Vec<&SplitUnit>> {
        if !(MIN_SPLIT_UNITS..=MAX_SPLIT_UNITS).contains(&self.units.len()) {
            return Err(crate::support::refusal(
                "fleet_placement_units",
                "units",
                "split requires 2–16 units",
            ));
        }
        let mut ordered: alloc::vec::Vec<_> = self.units.iter().collect();
        ordered.sort_unstable_by(|a, b| a.attempt.cmp(&b.attempt));
        let mut destinations = alloc::collections::BTreeSet::new();
        for unit in &ordered {
            unit.attempt.validate()?;
            if unit.fence == 0
                || !crate::support::bounded_token(&unit.destination, MAX_DESTINATION_BYTES)
            {
                return Err(crate::support::refusal(
                    "fleet_placement_units",
                    "units",
                    "each unit needs an exact fence and destination label",
                ));
            }
            destinations.insert(unit.destination.as_str());
        }
        if ordered
            .windows(2)
            .any(|pair| matches!(pair, [left, right] if left.attempt == right.attempt))
            || destinations.len() < MIN_SPLIT_UNITS
        {
            return Err(crate::support::refusal(
                "fleet_placement_units",
                "units",
                "split needs distinct attempts across at least two destinations",
            ));
        }
        Ok(ordered)
    }
}
