//! Admission validation rules for implementation work and source mappings.

pub(super) fn validate_work(
    work: &super::model::ImplementationWork,
    mapping: Option<&super::model::SourceMapping>,
    enrollment: &super::model::Enrollment,
) -> crate::types::CoreResult<()> {
    if work.schema != super::model::IMPLEMENTATION_WORK_SCHEMA {
        return Err(super::refusal(
            "implementation_schema",
            "work.schema",
            "work schema is unsupported",
        ));
    }
    if !is_valid_identifier(&work.repository, super::model::MAX_REPOSITORY_BYTES)
        || !is_valid_identifier(&work.project, 100)
        || !is_valid_identifier(&work.actor, super::model::MAX_ACTOR_BYTES)
    {
        return Err(super::refusal(
            "implementation_identity",
            "work.identity",
            "repository, project or actor is empty or malformed",
        ));
    }
    if !enrollment.repositories.contains(&work.repository)
        || !enrollment.actors.contains(&work.actor)
    {
        return Err(super::refusal(
            "implementation_unenrolled",
            "work.enrollment",
            "repository or actor is not enrolled for implementation",
        ));
    }
    if !is_valid_bounded(&work.title, super::model::MAX_TITLE_BYTES)
        || !is_valid_bounded(&work.requested_outcome, super::model::MAX_OUTCOME_BYTES)
    {
        return Err(super::refusal(
            "implementation_text_bound",
            "work.text",
            "work title or requested outcome exceeds its bound",
        ));
    }
    validate_work_bounds(work)?;
    validate_work_aliases(work, mapping)
}

fn validate_work_bounds(work: &super::model::ImplementationWork) -> crate::types::CoreResult<()> {
    if work.acceptance.len() > super::model::MAX_ACCEPTANCE || work.acceptance.is_empty() {
        return Err(super::refusal(
            "implementation_acceptance_bound",
            "work.acceptance",
            "acceptance obligations are missing or exceed their bound",
        ));
    }
    let mut obligation_ids = alloc::collections::BTreeSet::new();
    for obligation in &work.acceptance {
        if !is_valid_identifier(&obligation.id, 128)
            || !is_valid_bounded(&obligation.statement, super::model::MAX_OBLIGATION_BYTES)
            || !obligation_ids.insert(obligation.id.as_str())
        {
            return Err(super::refusal(
                "implementation_acceptance",
                "work.acceptance",
                "acceptance obligation is empty, oversized or duplicated",
            ));
        }
    }
    if work.dependencies.len() > super::model::MAX_DEPENDENCIES
        || work.permitted_paths.len() > super::model::MAX_PATHS
        || work.aliases.is_empty()
        || work.aliases.len() > super::model::MAX_ALIASES
        || work.permitted_effects.len() > super::model::MAX_EFFECTS
    {
        return Err(super::refusal(
            "implementation_bound",
            "work.bounds",
            "work list exceeds its reviewed bound",
        ));
    }
    if work.budget.attempts == 0
        || work.budget.attempts > super::model::MAX_ATTEMPTS_BOUND
        || work.budget.minutes_per_attempt == 0
        || work.budget.minutes_per_attempt > super::model::MAX_MINUTES_PER_ATTEMPT
    {
        return Err(super::refusal(
            "implementation_budget",
            "work.budget",
            "work budget is zero or exceeds its reviewed bound",
        ));
    }
    Ok(())
}

fn validate_work_aliases(
    work: &super::model::ImplementationWork,
    mapping: Option<&super::model::SourceMapping>,
) -> crate::types::CoreResult<()> {
    for path in &work.permitted_paths {
        if !is_valid_relative_path(path) {
            return Err(super::refusal(
                "implementation_path",
                "work.permitted_paths",
                "permitted path is absolute, escaping or malformed",
            ));
        }
    }
    for effect in &work.permitted_effects {
        if !is_valid_identifier(effect, 64) {
            return Err(super::refusal(
                "implementation_effect",
                "work.permitted_effects",
                "permitted effect is empty or malformed",
            ));
        }
    }
    if let Some(base) = &work.base {
        base.validate()?;
    }
    let mut aliases = alloc::collections::BTreeSet::new();
    for alias in &work.aliases {
        alias.source.validate()?;
        if !is_valid_identifier(&alias.native_id, 256) || !aliases.insert(alias) {
            return Err(super::refusal(
                "implementation_alias",
                "work.aliases",
                "source alias is empty or duplicated",
            ));
        }
    }
    if let Some(mapping) = mapping {
        validate_mapping(mapping, work)?;
    }
    Ok(())
}

fn validate_mapping(
    mapping: &super::model::SourceMapping,
    work: &super::model::ImplementationWork,
) -> crate::types::CoreResult<()> {
    // r[impl kiln.implementation.mapping]
    mapping.issue.source.validate()?;
    if mapping.tasks.is_empty() || mapping.tasks.len() > super::model::MAX_ALIASES {
        return Err(super::refusal(
            "implementation_mapping_bound",
            "work.mapping",
            "task mapping is empty or exceeds its bound",
        ));
    }
    let mut expected = alloc::collections::BTreeSet::new();
    expected.insert(&mapping.issue);
    for task in &mapping.tasks {
        task.source.validate()?;
        if !expected.insert(task) {
            return Err(super::refusal(
                "implementation_mapping_duplicate",
                "work.mapping",
                "task mapping repeats one source unit",
            ));
        }
    }
    let actual: alloc::collections::BTreeSet<&super::model::SourceRef> =
        work.aliases.iter().collect();
    if actual != expected {
        return Err(super::refusal(
            "implementation_mapping_forged",
            "work.mapping",
            "source mapping does not match the admitted aliases",
        ));
    }
    Ok(())
}

fn is_valid_identifier(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn is_valid_bounded(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.contains('\0')
}

fn is_valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= super::model::MAX_PATH_BYTES
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains("**"))
}
