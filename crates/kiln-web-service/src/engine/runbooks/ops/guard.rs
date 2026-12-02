pub(super) struct SingleScope {
    pub(super) derived: Option<kiln_core::fleet::FleetScope>,
    pub(super) write_scopes: Vec<String>,
}

pub(super) struct SingleClaimCheck<'a> {
    pub(super) runbook: &'a crate::runbooks::RunbookDefinition,
    pub(super) target_rule: &'a crate::runbooks::RunbookTarget,
    pub(super) project: &'a crate::profile::ProjectProfile,
    pub(super) derived: Option<&'a kiln_core::fleet::FleetScope>,
    pub(super) now_ms: u64,
}

pub(super) fn resolve_single_scopes(
    runbook: &crate::runbooks::RunbookDefinition,
    target_rule: &crate::runbooks::RunbookTarget,
    project: &crate::profile::ProjectProfile,
    requested_scope: Option<&str>,
) -> Result<Result<SingleScope, crate::engine::ApiResponse>, String> {
    if runbook.mode == crate::runbooks::RunbookMode::ReadOnly {
        return Ok(Ok(SingleScope {
            derived: None,
            write_scopes: Vec::new(),
        }));
    }
    if let Some(requested_scope) = requested_scope {
        let scope = match crate::fanouts::derive_write_scope(
            runbook,
            target_rule,
            project,
            Some(requested_scope),
        ) {
            Ok(scope) => scope,
            Err((status, code)) => return crate::engine::api::error(status, code).map(Err),
        };
        let text = scope.text();
        return Ok(Ok(SingleScope {
            derived: Some(scope),
            write_scopes: vec![text],
        }));
    }
    if let Some(cfg) = &runbook.fanout
        && !cfg.write_scopes.is_empty()
    {
        let write_scopes = cfg
            .write_scopes
            .iter()
            .map(|p| {
                if target_rule.repository.contains('/') {
                    format!("{} {p}", target_rule.repository)
                } else {
                    p.clone()
                }
            })
            .collect();
        return Ok(Ok(SingleScope {
            derived: None,
            write_scopes,
        }));
    }
    let root = project.scope.as_ref().map_or(".", |s| s.root.as_str());
    let write_scopes = if target_rule.repository.contains('/') {
        vec![format!("{} {root}", target_rule.repository)]
    } else {
        vec![root.to_owned()]
    };
    Ok(Ok(SingleScope {
        derived: None,
        write_scopes,
    }))
}

fn find_claim_conflict(
    check: &SingleClaimCheck<'_>,
    claims: &[kiln_core::fleet::FleetClaim],
) -> Option<String> {
    if !check.target_rule.repository.contains('/') {
        return None;
    }
    let scope_paths: Vec<&str> = if let Some(cfg) = &check.runbook.fanout
        && !cfg.write_scopes.is_empty()
    {
        cfg.write_scopes.iter().map(String::as_str).collect()
    } else {
        vec![
            check
                .project
                .scope
                .as_ref()
                .map_or(".", |s| s.root.as_str()),
        ]
    };
    for sp in scope_paths {
        if let Ok(scope) = kiln_core::fleet::parse_scope(&check.target_rule.repository, sp)
            && let Some(conflict) =
                kiln_core::implementation::find_claim_overlap(&scope, claims, check.now_ms)
        {
            return Some(crate::engine::fanouts::conflict_summary(&conflict));
        }
    }
    None
}

impl crate::engine::Engine {
    pub(super) fn single_claim_conflict(
        &self,
        check: &SingleClaimCheck<'_>,
    ) -> Result<Result<Option<String>, crate::engine::ApiResponse>, String> {
        if check.runbook.mode != crate::runbooks::RunbookMode::Mutating {
            return Ok(Ok(None));
        }
        let claims = match &self.fleet_claims {
            crate::engine::fanouts::FleetClaimsSnapshot::Unavailable => {
                return crate::engine::api::error(503, "fleet_unavailable").map(Err);
            }
            crate::engine::fanouts::FleetClaimsSnapshot::Unconfigured => return Ok(Ok(None)),
            crate::engine::fanouts::FleetClaimsSnapshot::Available(claims) => claims.as_slice(),
        };
        if let Some(scope) = check.derived {
            let conflict =
                kiln_core::implementation::find_claim_overlap(scope, claims, check.now_ms)
                    .map(|item| crate::engine::fanouts::conflict_summary(&item));
            return Ok(Ok(conflict));
        }
        Ok(Ok(find_claim_conflict(check, claims)))
    }
}
