#[derive(Clone, Debug)]
pub(super) struct TargetSpec<'a> {
    pub(super) target_rule: &'a crate::runbooks::RunbookTarget,
    pub(super) project: &'a crate::profile::ProjectProfile,
    pub(super) requested_ref: Option<String>,
}

pub(super) type ExpandedFanout =
    Result<(Vec<String>, Vec<kiln_core::implementation::FanoutChild>), (u16, &'static str)>;

pub(super) fn expand_fanout_children(
    req: super::ExpandTargetRequest<'_>,
    resolve_ref_source: impl Fn(
        &crate::profile::ProjectProfile,
        &str,
    ) -> Result<kiln_core::source::SourceResolution, (u16, &'static str)>,
    resolve_sha_source: impl Fn(
        &crate::profile::ProjectProfile,
        &crate::runbooks::RunbookTarget,
        &str,
    ) -> Result<kiln_core::source::SourceResolution, (u16, &'static str)>,
    allow_ref: impl Fn(&crate::runbooks::RunbookTarget, &str) -> Option<String>,
) -> ExpandedFanout {
    let max_targets = admit_expansion_bounds(&req)?;
    let mut selectors =
        Vec::with_capacity(req.targets.len().saturating_add(req.target_globs.len()));
    let mut candidates = collect_explicit_targets(&req, &mut selectors)?;
    let max_candidates = req.targets.len().saturating_add(
        req.target_globs
            .len()
            .saturating_mul(req.runbook.allowed_targets.len()),
    );
    candidates.reserve(max_candidates.saturating_sub(candidates.len()));
    collect_glob_targets(&req, &mut selectors, &mut candidates)?;
    let by_project = super::targets::resolve_candidates(
        &req,
        candidates,
        &resolve_ref_source,
        &resolve_sha_source,
        &allow_ref,
    )?;
    if by_project.is_empty() {
        return Err((400, "fanout_targets_empty"));
    }
    if by_project.len() > max_targets {
        return Err((400, "fanout_targets_bound"));
    }
    let children = super::targets::build_children(by_project)?;
    Ok((selectors, children))
}

fn admit_expansion_bounds(
    req: &super::ExpandTargetRequest<'_>,
) -> Result<usize, (u16, &'static str)> {
    if req
        .runbook
        .fanout
        .as_ref()
        .is_some_and(|config| !config.enabled)
    {
        return Err((409, "fanout_disabled"));
    }
    if req.targets.is_empty() && req.target_globs.is_empty() {
        return Err((400, "fanout_targets_empty"));
    }
    let max_targets = req
        .runbook
        .fanout
        .as_ref()
        .map_or(kiln_core::implementation::MAX_FANOUT_TARGETS, |config| {
            config.max_targets
        })
        .min(kiln_core::implementation::MAX_FANOUT_TARGETS);
    if req.targets.len() > max_targets {
        return Err((400, "fanout_targets_bound"));
    }
    if req.target_globs.len() > kiln_core::implementation::MAX_FANOUT_GLOBS {
        return Err((400, "fanout_glob_invalid"));
    }
    if req.targets.len().saturating_add(req.target_globs.len()) > max_targets {
        return Err((400, "fanout_targets_bound"));
    }
    if req.runbook.mode == crate::runbooks::RunbookMode::ReadOnly && req.scope_path.is_some() {
        return Err((400, "fanout_scope_invalid"));
    }
    Ok(max_targets)
}

fn collect_explicit_targets<'a>(
    req: &super::ExpandTargetRequest<'a>,
    selectors: &mut impl core::iter::Extend<String>,
) -> Result<Vec<TargetSpec<'a>>, (u16, &'static str)> {
    let mut candidates = Vec::with_capacity(req.targets.len());
    for raw in req.targets {
        if raw.is_empty()
            || raw.len() > 1280
            || raw
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err((400, "runbook_target_invalid"));
        }
        let (selector, requested_ref) = if raw.contains('@') {
            let (repo, raw_ref) = crate::runbooks::parse_target(raw).map_err(|code| (400, code))?;
            (repo, Some(raw_ref.to_owned()))
        } else {
            if raw.len() > 256 {
                return Err((400, "runbook_target_invalid"));
            }
            (raw.as_str(), None)
        };
        if selector.contains('*') || selector.contains('?') {
            return Err((400, "runbook_target_invalid"));
        }
        let Some(target_rule) = req.runbook.allowed_targets.iter().find(|rule| {
            rule.repository.eq_ignore_ascii_case(selector) || rule.project_id == selector
        }) else {
            return Err((400, "runbook_target_not_allowed"));
        };
        let Some(project) = crate::runbooks::match_project(req.service, &target_rule.project_id)
        else {
            return Err((404, "project_not_allowlisted"));
        };
        if !req.enrolled.contains(&project.id) {
            return Err((409, "project_not_enrolled"));
        }
        selectors.extend(core::iter::once(raw.clone()));
        candidates.push(TargetSpec {
            target_rule,
            project,
            requested_ref,
        });
    }
    Ok(candidates)
}

fn collect_glob_targets<'a>(
    req: &super::ExpandTargetRequest<'a>,
    selectors: &mut impl core::iter::Extend<String>,
    candidates: &mut impl core::iter::Extend<TargetSpec<'a>>,
) -> Result<(), (u16, &'static str)> {
    for raw_glob in req.target_globs {
        let (pattern, requested_ref) = parse_glob_selector(raw_glob)?;
        let mut matched_allowed = 0usize;
        let mut matched_enrolled = 0usize;
        for target_rule in &req.runbook.allowed_targets {
            if !kiln_core::implementation::glob_matches(
                pattern,
                &target_rule.repository,
                &target_rule.project_id,
            ) {
                continue;
            }
            matched_allowed += 1;
            if !req.enrolled.contains(&target_rule.project_id) {
                continue;
            }
            let Some(project) =
                crate::runbooks::match_project(req.service, &target_rule.project_id)
            else {
                return Err((404, "project_not_allowlisted"));
            };
            matched_enrolled += 1;
            candidates.extend(core::iter::once(TargetSpec {
                target_rule,
                project,
                requested_ref: requested_ref.clone(),
            }));
        }
        if matched_enrolled == 0 {
            if matched_allowed > 0 {
                return Err((409, "project_not_enrolled"));
            }
            return Err((400, "fanout_targets_empty"));
        }
        selectors.extend(core::iter::once(raw_glob.clone()));
    }
    Ok(())
}

fn parse_glob_selector(raw_glob: &str) -> Result<(&str, Option<String>), (u16, &'static str)> {
    if raw_glob.is_empty()
        || raw_glob.len() > 1280
        || raw_glob
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err((400, "fanout_glob_invalid"));
    }
    let (pattern, requested_ref) = if let Some((pat, raw_ref)) = raw_glob.split_once('@') {
        if raw_ref.is_empty()
            || raw_ref.len() > 1024
            || raw_ref.contains('@')
            || raw_ref.starts_with('-')
            || raw_ref.contains("..")
        {
            return Err((400, "fanout_glob_invalid"));
        }
        if crate::runbooks::is_hex40(raw_ref) {
            return Err((400, "runbook_target_not_allowed"));
        }
        (pat, Some(raw_ref.to_owned()))
    } else {
        (raw_glob, None)
    };
    if !kiln_core::implementation::valid_target_glob(pattern) {
        return Err((400, "fanout_glob_invalid"));
    }
    Ok((pattern, requested_ref))
}
