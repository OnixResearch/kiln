//! Teaching `409` conflict payloads: holder evidence, open neighbors, and free units.

/// Maximum open neighbors listed in one teaching conflict.
const MAX_OPEN_NEIGHBORS: usize = 32;
/// Maximum free units suggested in one teaching conflict.
const MAX_SUGGESTED_UNITS: usize = 16;
/// Suggested client back-off before retrying a refused whole-repository claim.
const POLICY_RETRY_AFTER_MS: u64 = 0;

/// Inputs describing one refused claim request.
pub(in crate::gateway) struct ConflictDetail<'a> {
    pub(in crate::gateway) code: &'a str,
    pub(in crate::gateway) error: String,
    pub(in crate::gateway) conflict: Option<&'a kiln_fleet_core::ClaimConflict>,
    pub(in crate::gateway) claims: &'a kiln_fleet_core::FleetClaimRegistry,
    pub(in crate::gateway) holder: &'a kiln_fleet_core::FleetAgent,
    pub(in crate::gateway) set: &'a super::plan::ScopeSet,
    pub(in crate::gateway) waiter: Option<&'a kiln_fleet_core::ClaimWaiter>,
    pub(in crate::gateway) now_ms: u64,
}

/// Live claim of another holder named by `conflict`, if any.
pub(in crate::gateway) fn conflicting_claim<'a>(
    claims: &'a kiln_fleet_core::FleetClaimRegistry,
    conflict: &kiln_fleet_core::ClaimConflict,
    now_ms: u64,
) -> Option<&'a kiln_fleet_core::FleetClaim> {
    let kiln_fleet_core::ClaimConflict::Claim { identity, .. } = conflict else {
        return None;
    };
    claims
        .claims
        .get(identity)
        .filter(|claim| claim.is_live(now_ms))
}

/// Build the teaching conflict response (`409`).
pub(in crate::gateway) fn conflict_response(input: &ConflictDetail<'_>) -> crate::http::Response {
    let held = input
        .conflict
        .and_then(|conflict| conflicting_claim(input.claims, conflict, input.now_ms));
    let neighbors = open_neighbors(input);
    let suggested = suggested_units(input);
    let retry_after_ms = held.map_or(POLICY_RETRY_AFTER_MS, |claim| {
        let carve_at = input
            .waiter
            .map_or(claim.expires_ms, |waiter| waiter.auto_carve_at_ms);
        carve_at.min(claim.expires_ms).saturating_sub(input.now_ms)
    });
    let orphaned = held.is_some_and(kiln_fleet_core::FleetClaim::is_orphaned);
    let orphaned_since_ms = held.and_then(|claim| claim.orphaned_since_ms);
    crate::http::Response::new(
        409,
        serde_json::json!({
            "outcome": "conflict",
            "code": input.code,
            "error": input.error,
            "conflict": input.conflict,
            "orphaned": orphaned,
            "orphaned_since_ms": orphaned_since_ms,
            "holder_touched": held.map(|claim| claim.touched.clone()).unwrap_or_default(),
            "holder_pinned": held.map(|claim| claim.pinned.clone()).unwrap_or_default(),
            "carved_units": held.map(|claim| claim.carved_units.clone()).unwrap_or_default(),
            "can_carve": held.is_some_and(|claim| claim.scope.is_whole_repo()),
            "repo": input.set.repo,
            "repo_units": input.set.units.units,
            "unit_source": input.set.units.source.label(),
            "suggested_units": suggested,
            "open_neighbors": neighbors,
            "waiter": input.waiter,
            "retry_after_ms": retry_after_ms,
        }),
    )
}

fn open_neighbors(input: &ConflictDetail<'_>) -> Vec<kiln_fleet_core::OpenNeighborView> {
    let Some(repo) = input.set.repo.as_deref() else {
        return Vec::new();
    };
    input
        .claims
        .live(input.now_ms)
        .filter(|claim| claim.scope.target_text() == repo && claim.holder != *input.holder)
        .take(MAX_OPEN_NEIGHBORS)
        .map(|claim| kiln_fleet_core::OpenNeighborView {
            identity: claim.identity.clone(),
            fence: claim.fence,
            holder: claim.holder.label(),
            scopes: claim
                .all_scopes()
                .map(kiln_fleet_core::FleetScope::text)
                .collect(),
            touched: claim.touched.clone(),
            expires_ms: claim.expires_ms,
            orphaned: claim.is_orphaned(),
            orphaned_since_ms: claim.orphaned_since_ms,
        })
        .collect()
}

/// Repository units no other live holder overlaps, preferring the requested ones.
fn suggested_units(input: &ConflictDetail<'_>) -> Vec<String> {
    let Some(repo) = input.set.repo.as_deref() else {
        return Vec::new();
    };
    let is_free = |unit: &str| {
        kiln_fleet_core::parse_scope(repo, unit).is_ok_and(|scope| {
            !input
                .claims
                .live(input.now_ms)
                .any(|claim| claim.holder != *input.holder && claim.overlaps_scope(&scope))
        })
    };
    let requested = input
        .set
        .scopes
        .iter()
        .filter_map(|scope| match &scope.path {
            kiln_fleet_core::ScopePath::Path(unit) => Some(unit.clone()),
            kiln_fleet_core::ScopePath::Whole => None,
        });
    let mut out: Vec<String> = Vec::new();
    for unit in requested.chain(input.set.units.known_units()) {
        if out.len() >= MAX_SUGGESTED_UNITS {
            break;
        }
        if !out.contains(&unit) && is_free(&unit) {
            out.push(unit);
        }
    }
    out
}
