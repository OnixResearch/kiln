/// Validates a fan-out target glob selector pattern (the portion before `@REF`).
#[must_use]
pub fn valid_target_glob(pattern: &str) -> bool {
    !pattern.is_empty()
        && pattern.len() <= 256
        && pattern.bytes().all(|byte| byte.is_ascii_graphic())
        && !pattern.contains('@')
        && crate::paths::valid_pattern(pattern)
}

/// Matches a fan-out target glob pattern against `repository` (if pattern
/// contains `/`, case-insensitively) or `project_id` (if pattern has no `/`).
#[must_use]
pub fn glob_matches(pattern: &str, repository: &str, project_id: &str) -> bool {
    if !valid_target_glob(pattern) {
        return false;
    }
    if pattern.contains('/') {
        let pat_lower = pattern.to_ascii_lowercase();
        let repo_lower = repository.to_ascii_lowercase();
        crate::paths::matches(&pat_lower, &repo_lower)
    } else {
        crate::paths::matches(pattern, project_id)
    }
}

/// Checks if `scope` overlaps any live fleet claim at `now_ms`.
#[must_use]
pub fn find_claim_overlap(
    scope: &crate::fleet_scope::FleetScope,
    claims: &[crate::fleet_claim_types::FleetClaim],
    now_ms: u64,
) -> Option<crate::fleet_claim_types::ClaimConflict> {
    claims
        .iter()
        .find(|claim| claim.is_live(now_ms) && crate::fleet_scope::overlaps(&claim.scope, scope))
        .map(|claim| crate::fleet_claim_types::ClaimConflict::Claim {
            identity: claim.identity.clone(),
            holder: claim.holder.label(),
            scope: claim.scope.text(),
        })
}
