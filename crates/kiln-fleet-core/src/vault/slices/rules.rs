//! Path classification, unit snapping, and handoff scope coverage checks.

use alloc::string::ToString;

/// Top-level directories whose default claim unit is two segments (`<dir>/<name>`).
pub const DEFAULT_TWO_SEGMENT_PREFIXES: &[&str] =
    &["crates", "packages", "modules", "checks", "runtime"];

/// Classify one repo-relative path using `manifest` (if present) or default heuristics.
///
/// Precedence:
/// 1. `manifest.generated` -> [`super::PathClaimClass::Generated`]
/// 2. `manifest.shared_append` -> [`super::PathClaimClass::SharedAppend`]
/// 3. `manifest.units` -> [`super::PathClaimClass::ExclusiveUnit`]
/// 4. Default heuristic: two segments for `crates/<n>`, `packages/<n>`, `modules/<n>`,
///    `checks/<n>`, `runtime/<n>`, else top-level directory or root file name.
#[must_use]
pub fn classify_path(
    manifest: Option<&super::ClaimUnitManifest>,
    path: &str,
) -> super::PathClaimClass {
    let norm = super::matcher::normalize_repo_path(path);
    if norm.is_empty() {
        return super::PathClaimClass::ExclusiveUnit(
            crate::scope::WHOLE_REPOSITORY_PATH.to_string(),
        );
    }
    if let Some(m) = manifest {
        if m.generated
            .iter()
            .any(|pat| super::matcher::glob_matches_path(pat, norm))
        {
            return super::PathClaimClass::Generated;
        }
        if m.shared_append
            .iter()
            .any(|pat| super::matcher::glob_matches_path(pat, norm))
        {
            return super::PathClaimClass::SharedAppend;
        }
        for pat in &m.units {
            if let Some(unit) = super::matcher::match_unit_pattern(pat, norm) {
                return super::PathClaimClass::ExclusiveUnit(unit);
            }
        }
    }
    super::PathClaimClass::ExclusiveUnit(default_unit_for(norm))
}

fn default_unit_for(norm: &str) -> alloc::string::String {
    let mut segs = norm.split('/');
    let Some(first) = segs.next() else {
        return crate::scope::WHOLE_REPOSITORY_PATH.to_string();
    };
    if DEFAULT_TWO_SEGMENT_PREFIXES.contains(&first)
        && let Some(second) = segs.next()
    {
        return alloc::format!("{first}/{second}");
    }
    first.to_string()
}

/// Deduplicated, sorted exclusive claim unit names covered by `paths`.
#[must_use]
pub fn distinct_units<S: AsRef<str>>(
    manifest: Option<&super::ClaimUnitManifest>,
    paths: &[S],
) -> alloc::vec::Vec<alloc::string::String> {
    let mut units = alloc::collections::BTreeSet::new();
    for path in paths {
        if let super::PathClaimClass::ExclusiveUnit(unit) = classify_path(manifest, path.as_ref()) {
            units.insert(unit);
        }
    }
    units.into_iter().collect()
}

/// Snap repo-relative `paths` into canonical exclusive [`crate::scope::FleetScope`] values
/// plus sorted lists of shared-append and generated paths.
///
/// # Errors
/// Returns a scope diagnostic if `repo` or any snapped unit path is not a valid fleet scope.
pub fn snap_paths_to_units<S: AsRef<str>>(
    manifest: Option<&super::ClaimUnitManifest>,
    repo: &str,
    paths: &[S],
) -> crate::types::CoreResult<super::SnappedClaimPaths> {
    let _repo_check = crate::scope::parse_scope(repo, crate::scope::WHOLE_REPOSITORY_PATH)?;
    let mut exclusive = alloc::collections::BTreeSet::new();
    let mut shared = alloc::collections::BTreeSet::new();
    let mut generated = alloc::collections::BTreeSet::new();

    for raw in paths {
        let norm = super::matcher::normalize_repo_path(raw.as_ref());
        match classify_path(manifest, norm) {
            super::PathClaimClass::Generated => {
                generated.insert(norm.to_string());
            }
            super::PathClaimClass::SharedAppend => {
                shared.insert(norm.to_string());
            }
            super::PathClaimClass::ExclusiveUnit(unit) => {
                let scope = crate::scope::parse_scope(repo, &unit)?;
                exclusive.insert(scope);
            }
        }
    }

    Ok(super::SnappedClaimPaths {
        exclusive_scopes: exclusive.into_iter().collect(),
        shared_paths: shared.into_iter().collect(),
        generated_paths: generated.into_iter().collect(),
    })
}

/// Inputs for evaluating handoff file coverage against live fleet claims.
#[derive(Clone, Copy, Debug)]
pub struct HandoffCheckInput<'a, S> {
    pub manifest: Option<&'a super::ClaimUnitManifest>,
    pub repo: &'a str,
    pub files: &'a [S],
    pub now_ms: u64,
}

/// Evaluate whether `holder`'s modified `files` in `repo` are covered by their live claims,
/// safe to auto-widen, or blocked behind another holder's live claim.
///
/// # Errors
/// Returns a scope diagnostic if `repo` or any snapped unit path is not a valid fleet scope.
pub fn check_handoff_files<S: AsRef<str>>(
    registry: &crate::claims::FleetClaimRegistry,
    holder: &crate::claims::FleetAgent,
    input: &HandoffCheckInput<'_, S>,
) -> crate::types::CoreResult<super::HandoffScopeDecision> {
    let snapped = snap_paths_to_units(input.manifest, input.repo, input.files)?;
    let mut uncovered = alloc::vec::Vec::with_capacity(snapped.exclusive_scopes.len());
    for scope in snapped.exclusive_scopes {
        let is_covered = registry
            .live(input.now_ms)
            .any(|claim| claim.holder == *holder && claim.covers_scope(&scope));
        if !is_covered {
            uncovered.push(scope);
        }
    }
    if uncovered.is_empty() {
        return Ok(super::HandoffScopeDecision::Covered);
    }
    let blocking_fence = uncovered
        .iter()
        .flat_map(|scope| {
            registry
                .live(input.now_ms)
                .filter(move |claim| claim.holder != *holder && claim.overlaps_scope(scope))
                .map(|claim| claim.fence)
        })
        .max();
    if let Some(blocking_fence) = blocking_fence {
        return Ok(super::HandoffScopeDecision::EnqueueAfter {
            blocking_fence,
            scopes: uncovered,
        });
    }
    Ok(super::HandoffScopeDecision::AutoWiden(uncovered))
}
