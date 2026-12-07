mod advance;
mod control;
mod dispatch;
mod list;
mod support;
mod sync;

#[derive(Clone, Debug, Default)]
pub enum FleetClaimsSnapshot {
    #[default]
    Unconfigured,
    Available(Vec<kiln_fleet_core::FleetClaim>),
    Unavailable,
}

impl super::Engine {
    pub fn set_fleet_claims_snapshot(&mut self, snapshot: FleetClaimsSnapshot) {
        self.fleet_claims = snapshot;
    }
}

fn conflict_scope(conflict: &kiln_fleet_core::ClaimConflict) -> &str {
    match conflict {
        kiln_fleet_core::ClaimConflict::Claim { scope, .. }
        | kiln_fleet_core::ClaimConflict::Attempt { scope, .. }
        | kiln_fleet_core::ClaimConflict::Foreign { scope, .. } => scope,
    }
}

pub(in crate::engine) fn conflict_summary(conflict: &kiln_fleet_core::ClaimConflict) -> String {
    match conflict {
        kiln_fleet_core::ClaimConflict::Claim { holder, scope, .. } => {
            format!("{scope} ({holder})")
        }
        kiln_fleet_core::ClaimConflict::Attempt { attempt, scope } => {
            format!("{scope} (attempt {})", attempt.as_str())
        }
        kiln_fleet_core::ClaimConflict::Foreign { author, scope, .. } => {
            format!("{scope} ({author})")
        }
    }
}
