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
    Available(Vec<kiln_core::fleet::FleetClaim>),
    Unavailable,
}

impl super::Engine {
    pub fn set_fleet_claims_snapshot(&mut self, snapshot: FleetClaimsSnapshot) {
        self.fleet_claims = snapshot;
    }
}

fn conflict_scope(conflict: &kiln_core::fleet::ClaimConflict) -> &str {
    match conflict {
        kiln_core::fleet::ClaimConflict::Claim { scope, .. }
        | kiln_core::fleet::ClaimConflict::Attempt { scope, .. }
        | kiln_core::fleet::ClaimConflict::Foreign { scope, .. } => scope,
    }
}

pub(in crate::engine) fn conflict_summary(conflict: &kiln_core::fleet::ClaimConflict) -> String {
    match conflict {
        kiln_core::fleet::ClaimConflict::Claim { holder, scope, .. } => {
            format!("{scope} ({holder})")
        }
        kiln_core::fleet::ClaimConflict::Attempt { attempt, scope } => {
            format!("{scope} (attempt {})", attempt.as_str())
        }
        kiln_core::fleet::ClaimConflict::Foreign { author, scope, .. } => {
            format!("{scope} ({author})")
        }
    }
}
