pub(super) struct ResolvedEntry {
    pub(super) project_id: String,
    pub(super) repository: String,
    pub(super) resolved_reference: String,
    pub(super) target: String,
    pub(super) source_revision: String,
    pub(super) source: kiln_core::source::SourceResolution,
    pub(super) write_scope: Option<kiln_core::fleet::FleetScope>,
}

pub(super) fn resolve_candidates(
    req: &super::ExpandTargetRequest<'_>,
    candidates: Vec<super::plan::TargetSpec<'_>>,
    resolve_ref_source: &impl Fn(
        &crate::profile::ProjectProfile,
        &str,
    )
        -> Result<kiln_core::source::SourceResolution, (u16, &'static str)>,
    resolve_sha_source: &impl Fn(
        &crate::profile::ProjectProfile,
        &crate::runbooks::RunbookTarget,
        &str,
    )
        -> Result<kiln_core::source::SourceResolution, (u16, &'static str)>,
    allow_ref: &impl Fn(&crate::runbooks::RunbookTarget, &str) -> Option<String>,
) -> Result<std::collections::BTreeMap<String, ResolvedEntry>, (u16, &'static str)> {
    let max_entries = candidates.len();
    let mut by_project: std::collections::BTreeMap<String, ResolvedEntry> =
        std::collections::BTreeMap::new();
    for spec in candidates {
        let (resolved_reference, source) = match spec.requested_ref.as_deref() {
            Some(raw_ref) if crate::runbooks::is_hex40(raw_ref) => {
                if !spec.target_rule.allow_commit_sha {
                    return Err((400, "runbook_target_not_allowed"));
                }
                let src = resolve_sha_source(spec.project, spec.target_rule, raw_ref)?;
                (raw_ref.to_owned(), src)
            }
            other => {
                let candidate_ref = other.unwrap_or(spec.project.reference.as_str());
                let Some(admitted_ref) = allow_ref(spec.target_rule, candidate_ref) else {
                    return Err((400, "runbook_target_not_allowed"));
                };
                let src = resolve_ref_source(spec.project, &admitted_ref)?;
                (admitted_ref, src)
            }
        };
        let write_scope = if req.runbook.mode == crate::runbooks::RunbookMode::Mutating {
            Some(derive_write_scope(
                req.runbook,
                spec.target_rule,
                spec.project,
                req.scope_path,
            )?)
        } else {
            None
        };
        let source_revision = source.exact_revision.native_id.as_str().to_owned();
        let target_label = format!("{}@{}", spec.target_rule.repository, resolved_reference);
        let entry = ResolvedEntry {
            project_id: spec.project.id.clone(),
            repository: spec.target_rule.repository.clone(),
            resolved_reference,
            target: target_label,
            source_revision,
            source,
            write_scope,
        };
        if let Some(existing) = by_project.get(&entry.project_id) {
            if existing.resolved_reference != entry.resolved_reference
                || existing.source_revision != entry.source_revision
                || existing.write_scope != entry.write_scope
            {
                return Err((400, "fanout_duplicate_target"));
            }
            continue;
        }
        if by_project.len() >= max_entries {
            return Err((400, "fanout_targets_bound"));
        }
        by_project.insert(entry.project_id.clone(), entry);
    }
    Ok(by_project)
}

pub(super) fn build_children(
    by_project: std::collections::BTreeMap<String, ResolvedEntry>,
) -> Result<Vec<kiln_core::implementation::FanoutChild>, (u16, &'static str)> {
    let mut ordered: Vec<ResolvedEntry> = by_project.into_values().collect();
    ordered.sort_by(|left, right| {
        left.project_id
            .cmp(&right.project_id)
            .then_with(|| left.repository.cmp(&right.repository))
            .then_with(|| left.resolved_reference.cmp(&right.resolved_reference))
    });
    let mut children = Vec::with_capacity(ordered.len());
    for (idx, entry) in ordered.into_iter().enumerate() {
        let index = u16::try_from(idx).map_err(|_| (400, "fanout_targets_bound"))?;
        children.push(kiln_core::implementation::FanoutChild {
            index,
            target: entry.target,
            repository: entry.repository,
            project_id: entry.project_id,
            resolved_reference: entry.resolved_reference,
            source_revision: entry.source_revision,
            source: entry.source,
            write_scope: entry.write_scope,
            status: kiln_core::implementation::FanoutChildStatus::Pending,
            run_id: None,
            outcome_detail: None,
            reason: None,
            admitted_at_ms: None,
            completed_at_ms: None,
        });
    }
    Ok(children)
}

pub(crate) fn derive_write_scope(
    runbook: &crate::runbooks::RunbookDefinition,
    target_rule: &crate::runbooks::RunbookTarget,
    project: &crate::profile::ProjectProfile,
    scope_path: Option<&str>,
) -> Result<kiln_core::fleet::FleetScope, (u16, &'static str)> {
    if !target_rule.repository.contains('/') {
        return Err((400, "fanout_scope_invalid"));
    }
    let project_root = project
        .scope
        .as_ref()
        .map_or(".", |scope| scope.root.as_str());
    let project_scope = kiln_core::fleet::parse_scope(&target_rule.repository, project_root)
        .map_err(|_| (400, "fanout_scope_invalid"))?;
    if let Some(requested) = scope_path {
        let requested_scope = kiln_core::fleet::parse_scope(&target_rule.repository, requested)
            .map_err(|_| (400, "fanout_scope_invalid"))?;
        if !kiln_core::fleet::contains_scope(&project_scope, &requested_scope) {
            return Err((400, "fanout_scope_widening"));
        }
        if let Some(fanout) = &runbook.fanout
            && !fanout.write_scopes.is_empty()
        {
            let is_allowed = fanout.write_scopes.iter().any(|declared| {
                kiln_core::fleet::parse_scope(&target_rule.repository, declared).is_ok_and(
                    |declared_scope| {
                        kiln_core::fleet::contains_scope(&declared_scope, &requested_scope)
                    },
                )
            });
            if !is_allowed {
                return Err((400, "fanout_scope_widening"));
            }
        }
        return Ok(requested_scope);
    }
    if let Some(fanout) = &runbook.fanout
        && !fanout.write_scopes.is_empty()
    {
        if fanout.write_scopes.len() == 1
            && let Some(single) = fanout.write_scopes.first()
        {
            let declared_scope = kiln_core::fleet::parse_scope(&target_rule.repository, single)
                .map_err(|_| (400, "fanout_scope_invalid"))?;
            if kiln_core::fleet::contains_scope(&project_scope, &declared_scope) {
                return Ok(declared_scope);
            }
            if kiln_core::fleet::contains_scope(&declared_scope, &project_scope) {
                return Ok(project_scope);
            }
            return Err((400, "fanout_scope_widening"));
        }
        return Err((400, "fanout_scope_required"));
    }
    Ok(project_scope)
}
