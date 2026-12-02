use std::io::Read as _;

fn resolve_path(
    raw: &str,
    field: &str,
    base_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    super::schema::validate_path_str(raw, &format!("workspace config field '{field}'"))?;
    let path = std::path::Path::new(raw);
    if path.is_absolute() || base_dir.as_os_str().is_empty() {
        Ok(path.to_path_buf())
    } else {
        Ok(base_dir.join(path))
    }
}

fn resolve_optional_path(
    raw: Option<&str>,
    field: &str,
    base_dir: &std::path::Path,
) -> Result<Option<std::path::PathBuf>, String> {
    raw.map(|value| resolve_path(value, field, base_dir))
        .transpose()
}

fn populate_ci_and_review(
    options: &mut crate::server::Options,
    parsed: &super::schema::WorkspaceConfigFile,
    base_dir: &std::path::Path,
) -> Result<(), String> {
    if let Some(ci) = parsed.ci.as_ref() {
        options.automation =
            resolve_optional_path(ci.automation.as_deref(), "ci.automation", base_dir)?;
        options.workers = resolve_optional_path(ci.workers.as_deref(), "ci.workers", base_dir)?;
        options.cache = resolve_optional_path(ci.cache.as_deref(), "ci.cache", base_dir)?;
        options.runbooks = resolve_optional_path(ci.runbooks.as_deref(), "ci.runbooks", base_dir)?;
        options.runbooks_dir =
            resolve_optional_path(ci.runbooks_dir.as_deref(), "ci.runbooks_dir", base_dir)?;
        options.execution_artifacts = resolve_optional_path(
            ci.execution_artifacts.as_deref(),
            "ci.execution_artifacts",
            base_dir,
        )?;
    }
    if let Some(review) = parsed.review.as_ref() {
        options.reviews =
            resolve_optional_path(review.reviews.as_deref(), "review.reviews", base_dir)?;
        options.code_review = resolve_optional_path(
            review.code_review.as_deref(),
            "review.code_review",
            base_dir,
        )?;
        options.work = resolve_optional_path(review.work.as_deref(), "review.work", base_dir)?;
        options.cobs = resolve_optional_path(review.cobs.as_deref(), "review.cobs", base_dir)?;
        options.artifact_previews = resolve_optional_path(
            review.artifact_previews.as_deref(),
            "review.artifact_previews",
            base_dir,
        )?;
        options.preview_observations = resolve_optional_path(
            review.preview_observations.as_deref(),
            "review.preview_observations",
            base_dir,
        )?;
    }
    Ok(())
}

fn populate_sections(
    options: &mut crate::server::Options,
    parsed: &super::schema::WorkspaceConfigFile,
    base_dir: &std::path::Path,
) -> Result<(), String> {
    populate_ci_and_review(options, parsed, base_dir)?;
    if let Some(cairn) = parsed.cairn.as_ref() {
        options.cairn_authoring =
            resolve_optional_path(cairn.authoring.as_deref(), "cairn.authoring", base_dir)?;
        options.lattice_authoring = resolve_optional_path(
            cairn.lattice_authoring.as_deref(),
            "cairn.lattice_authoring",
            base_dir,
        )?;
        options.lattice_drafts = resolve_optional_path(
            cairn.lattice_drafts.as_deref(),
            "cairn.lattice_drafts",
            base_dir,
        )?;
    }
    if let Some(obs) = parsed.observations.as_ref() {
        options.inventory =
            resolve_optional_path(obs.inventory.as_deref(), "observations.inventory", base_dir)?;
        options.implementation_work = resolve_optional_path(
            obs.implementation_work.as_deref(),
            "observations.implementation_work",
            base_dir,
        )?;
        options.campaign_controls = resolve_optional_path(
            obs.campaign_controls.as_deref(),
            "observations.campaign_controls",
            base_dir,
        )?;
        options.dispatch_recovery = resolve_optional_path(
            obs.dispatch_recovery.as_deref(),
            "observations.dispatch_recovery",
            base_dir,
        )?;
        options.native_runtime_evidence = resolve_optional_path(
            obs.native_runtime_evidence.as_deref(),
            "observations.native_runtime_evidence",
            base_dir,
        )?;
        options.delivery_observations = resolve_optional_path(
            obs.delivery_observations.as_deref(),
            "observations.delivery_observations",
            base_dir,
        )?;
    }
    Ok(())
}

/// Pure core parser for a `kiln.factory-workspace.v1` JSON manifest.
pub fn parse_workspace_config(
    raw: &str,
    base_dir: &std::path::Path,
) -> Result<(std::path::PathBuf, crate::server::Options), String> {
    if raw.len() > super::MAX_WORKSPACE_CONFIG_BYTES {
        return Err(format!(
            "workspace config exceeds {} bytes",
            super::MAX_WORKSPACE_CONFIG_BYTES
        ));
    }
    let parsed: super::schema::WorkspaceConfigFile =
        serde_json::from_str(raw).map_err(|err| format!("invalid workspace config JSON: {err}"))?;
    if parsed.schema.as_deref() != Some(super::WORKSPACE_CONFIG_SCHEMA) {
        return Err(format!(
            "workspace config schema must be '{}'",
            super::WORKSPACE_CONFIG_SCHEMA
        ));
    }
    let profile_raw = parsed
        .profile
        .as_deref()
        .ok_or_else(|| "workspace config requires a 'profile' path".to_owned())?;
    let profile = resolve_path(profile_raw, "profile", base_dir)?;
    let raw_roots = parsed.repository_roots.as_deref().unwrap_or(&[]);
    if raw_roots.len() > super::MAX_REPOSITORY_ROOTS {
        return Err(format!(
            "workspace config repository_roots exceeds {} entries",
            super::MAX_REPOSITORY_ROOTS
        ));
    }
    let mut repository_roots = Vec::with_capacity(raw_roots.len());
    for root in raw_roots {
        repository_roots.push(resolve_path(root, "repository_roots", base_dir)?);
    }
    let mut options = crate::server::Options::default();
    populate_sections(&mut options, &parsed, base_dir)?;
    options.access = resolve_optional_path(parsed.access.as_deref(), "access", base_dir)?;
    options.sources = resolve_optional_path(parsed.sources.as_deref(), "sources", base_dir)?;
    options.fleet = resolve_optional_path(parsed.fleet.as_deref(), "fleet", base_dir)?;
    options.repository_roots = repository_roots;
    Ok((profile, options))
}

/// Thin imperative shell reading and validating a workspace config JSON file from disk.
pub fn load_workspace_config(
    path: &std::path::Path,
) -> Result<(std::path::PathBuf, crate::server::Options), String> {
    let file = std::fs::File::open(path).map_err(|err| {
        format!(
            "workspace config {} cannot be opened: {err}",
            path.display()
        )
    })?;
    if let Ok(metadata) = file.metadata()
        && metadata.len() > super::MAX_WORKSPACE_CONFIG_BYTES as u64
    {
        return Err(format!(
            "workspace config exceeds {} bytes",
            super::MAX_WORKSPACE_CONFIG_BYTES
        ));
    }
    let mut bytes = Vec::new();
    file.take((super::MAX_WORKSPACE_CONFIG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("workspace config {} cannot be read: {err}", path.display()))?;
    if bytes.len() > super::MAX_WORKSPACE_CONFIG_BYTES {
        return Err(format!(
            "workspace config exceeds {} bytes",
            super::MAX_WORKSPACE_CONFIG_BYTES
        ));
    }
    let raw = std::str::from_utf8(&bytes)
        .map_err(|_| "workspace config must be valid UTF-8".to_owned())?;
    let base_dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    parse_workspace_config(raw, base_dir)
}
