//! Validation of individual runbook definitions, lattice graphs, params, targets, and fanout.

const MAX_FANOUT_WRITE_SCOPES: usize = 32;

pub(super) fn verify_definition(
    runbook: &super::super::spec::RunbookDefinition,
) -> Result<(), String> {
    if !super::syntax::valid_display_text(&runbook.display_name)
        || !super::syntax::valid_description_text(&runbook.description)
    {
        return Err("runbook registry display metadata invalid".into());
    }
    if runbook.mode == super::super::RunbookMode::ReadOnly
        && runbook.approval_gate != super::super::spec::ApprovalGate::None
    {
        return Err("read_only runbook cannot declare approval_gate".into());
    }
    let node_ids = verify_lattice(&runbook.lattice)?;
    verify_params(&runbook.params, &node_ids)?;
    verify_targets(&runbook.allowed_targets)?;
    if let Some(fanout) = &runbook.fanout {
        verify_fanout(runbook.mode, fanout)?;
    }
    Ok(())
}

fn verify_lattice(
    lattice: &super::super::spec::RunbookLattice,
) -> Result<std::collections::BTreeSet<&str>, String> {
    if let Some(bundle_id) = &lattice.bundle_id
        && !super::syntax::valid_runbook_id(bundle_id)
    {
        return Err("runbook lattice bundle_id invalid".into());
    }
    if !super::syntax::is_hex64(&lattice.bundle_identity)
        || !super::syntax::is_hex64(&lattice.workflow_revision)
        || !super::syntax::valid_lattice_label(&lattice.workflow_name)
    {
        return Err("runbook lattice identity or workflow name invalid".into());
    }
    if lattice.nodes.is_empty()
        || lattice.nodes.len() > super::super::spec::MAX_NODES
        || lattice.edges.len() > super::super::spec::MAX_EDGES
    {
        return Err("runbook lattice graph outside bounds".into());
    }
    let mut node_ids = std::collections::BTreeSet::new();
    for node in &lattice.nodes {
        if !super::syntax::valid_lattice_label(&node.id)
            || !node_ids.insert(node.id.as_str())
            || !matches!(node.kind.as_str(), "build" | "review" | "test")
            || !matches!(node.adapter_kind.as_str(), "local" | "remote")
            || !super::syntax::is_hex64(&node.operation_identity)
        {
            return Err("runbook lattice node invalid".into());
        }
    }
    let mut edge_keys = std::collections::BTreeSet::new();
    for edge in &lattice.edges {
        if !edge_keys.insert((edge.source.as_str(), edge.target.as_str())) {
            return Err("runbook lattice edge duplicated".into());
        }
    }
    if !super::syntax::is_dag(&lattice.nodes, &lattice.edges) {
        return Err("runbook lattice graph invalid or cyclic".into());
    }
    Ok(node_ids)
}

fn verify_params(
    params: &[super::super::spec::ParamDeclaration],
    node_ids: &std::collections::BTreeSet<&str>,
) -> Result<(), String> {
    if params.len() > super::super::spec::MAX_PARAMS {
        return Err("runbook params exceed bound".into());
    }
    let mut param_names = std::collections::BTreeSet::new();
    let mut binding_keys = std::collections::BTreeSet::new();
    for param in params {
        if !super::syntax::valid_param_name(&param.name) || !param_names.insert(param.name.as_str())
        {
            return Err("runbook param name invalid or duplicated".into());
        }
        verify_param_type(&param.param_type)?;
        verify_param_default(param)?;
        verify_param_bindings(param, node_ids, &mut binding_keys)?;
        verify_param_secret_names(param)?;
    }
    Ok(())
}

fn verify_param_type(param_type: &super::super::spec::ParamType) -> Result<(), String> {
    match param_type {
        super::super::spec::ParamType::Bool {} => Ok(()),
        super::super::spec::ParamType::Integer { min, max } => {
            if min > max {
                return Err("runbook integer param bounds invalid".into());
            }
            Ok(())
        }
        super::super::spec::ParamType::Enum { values } => {
            let mut unique = std::collections::BTreeSet::new();
            if values.is_empty()
                || values.len() > super::super::spec::MAX_ENUM_VALUES
                || values.iter().any(|value| {
                    !super::syntax::valid_enum_token(value) || !unique.insert(value.as_str())
                })
            {
                return Err("runbook enum param values invalid".into());
            }
            Ok(())
        }
        super::super::spec::ParamType::RelativePath { max_bytes } => {
            if *max_bytes == 0 || *max_bytes > super::super::spec::MAX_RELATIVE_PATH_BYTES {
                return Err("runbook relative_path max_bytes invalid".into());
            }
            Ok(())
        }
    }
}

fn verify_param_default(param: &super::super::spec::ParamDeclaration) -> Result<(), String> {
    match (param.required, &param.default) {
        (true, None) => Ok(()),
        (false, Some(default)) => {
            super::super::inputs::check_param_value_bounds(&param.param_type, default)
                .map_err(|_| "runbook param default invalid")?;
            if matches!(
                param.param_type,
                super::super::spec::ParamType::RelativePath { .. }
            ) && let super::super::spec::ParamValue::Text(text) = default
                && super::super::screen::is_secret_value(text)
            {
                return Err("runbook param default looks secret-like".into());
            }
            Ok(())
        }
        (true, Some(_)) | (false, None) => {
            Err("runbook param required/default invariant violated".into())
        }
    }
}

fn verify_param_bindings<'a>(
    param: &'a super::super::spec::ParamDeclaration,
    node_ids: &std::collections::BTreeSet<&str>,
    binding_keys: &mut std::collections::BTreeSet<(&'a str, &'a str)>,
) -> Result<(), String> {
    if param.bindings.is_empty() || param.bindings.len() > super::super::spec::MAX_PARAM_BINDINGS {
        return Err("runbook param bindings outside bounds".into());
    }
    for binding in &param.bindings {
        if !node_ids.contains(binding.node.as_str())
            || !super::syntax::valid_param_env_key(&binding.shell_env)
            || !binding_keys.insert((binding.node.as_str(), binding.shell_env.as_str()))
        {
            return Err("runbook param binding invalid or duplicated".into());
        }
    }
    Ok(())
}

fn verify_param_secret_names(param: &super::super::spec::ParamDeclaration) -> Result<(), String> {
    if !matches!(
        param.param_type,
        super::super::spec::ParamType::RelativePath { .. }
    ) {
        return Ok(());
    }
    let has_secret_name = super::super::screen::is_secret_identifier(&param.name)
        || param.bindings.iter().any(|binding| {
            binding
                .shell_env
                .strip_prefix(super::super::spec::PARAM_ENV_PREFIX)
                .is_some_and(super::super::screen::is_secret_identifier)
        });
    if has_secret_name {
        return Err("runbook relative_path param name looks secret-like".into());
    }
    Ok(())
}

fn verify_targets(targets: &[super::super::spec::RunbookTarget]) -> Result<(), String> {
    if targets.is_empty() || targets.len() > super::super::spec::MAX_TARGETS {
        return Err("runbook allowed_targets outside bounds".into());
    }
    let mut target_repos = std::collections::BTreeSet::new();
    let mut target_projects = std::collections::BTreeSet::new();
    for target in targets {
        if !super::syntax::valid_repository_name(&target.repository)
            || !target_repos.insert(target.repository.as_str())
            || !crate::profile::identifier(&target.project_id)
            || !target_projects.insert(target.project_id.as_str())
        {
            return Err("runbook allowed_target repository or project_id invalid".into());
        }
        verify_target_refs(&target.references)?;
    }
    Ok(())
}

fn verify_target_refs(references: &[String]) -> Result<(), String> {
    if references.is_empty() || references.len() > super::super::spec::MAX_TARGET_REFS {
        return Err("runbook target references outside bounds".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    for reference in references {
        if !super::syntax::valid_reference(reference) || !seen.insert(reference.as_str()) {
            return Err("runbook target reference invalid or duplicated".into());
        }
    }
    Ok(())
}

fn verify_fanout(
    mode: super::super::RunbookMode,
    fanout: &super::super::spec::RunbookFanoutConfig,
) -> Result<(), String> {
    if fanout.default_max_concurrency == 0
        || fanout.default_max_concurrency > fanout.max_concurrency_limit
        || fanout.max_concurrency_limit > kiln_core::implementation::MAX_FANOUT_CONCURRENCY
    {
        return Err("runbook fanout concurrency bounds invalid".into());
    }
    if fanout.default_budget_cap == 0
        || fanout.default_budget_cap > fanout.max_budget_cap
        || fanout.max_budget_cap > kiln_core::implementation::MAX_FANOUT_BUDGET_UNITS
    {
        return Err("runbook fanout budget bounds invalid".into());
    }
    if fanout.max_targets == 0 || fanout.max_targets > kiln_core::implementation::MAX_FANOUT_TARGETS
    {
        return Err("runbook fanout max_targets bound invalid".into());
    }
    if fanout.write_scopes.len() > MAX_FANOUT_WRITE_SCOPES {
        return Err("runbook fanout write_scopes exceeds bound".into());
    }
    if mode == super::super::RunbookMode::ReadOnly && !fanout.write_scopes.is_empty() {
        return Err("read_only runbook cannot declare fanout write_scopes".into());
    }
    let mut seen_scopes = std::collections::BTreeSet::new();
    for scope in &fanout.write_scopes {
        if !super::syntax::valid_write_scope_path(scope) || !seen_scopes.insert(scope.as_str()) {
            return Err("runbook fanout write_scope invalid or duplicated".into());
        }
    }
    Ok(())
}
