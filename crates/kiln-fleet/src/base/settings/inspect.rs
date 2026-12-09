use std::io::Read;

/// Structured output of zero-side-effect `kiln-fleet check-config` validation.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ConfigCheckReport {
    pub ok: bool,
    pub valid: bool,
    pub schema: String,
    pub machine: String,
    pub listen: Vec<String>,
    pub dispatch: bool,
    pub swarm: bool,
    pub linear_mirror: bool,
    pub slurm_enabled: bool,
    pub peers: usize,
    pub cairn_roots: usize,
    pub user_hc_connections: usize,
    pub merge_train_hooks: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub herdr_core_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inventory_machines: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enrollment_repositories: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enrollment_actors: Option<usize>,
    pub skip_path_existence: bool,
}

/// Purely parse and validate an `enrollment.json` document.
///
/// # Errors
/// Returns a diagnostic for malformed JSON, unknown fields, or invalid repository/actor entries.
pub fn validate_enrollment_json(bytes: &[u8]) -> Result<kiln_impl_core::Enrollment, String> {
    let enrollment: kiln_impl_core::Enrollment = serde_json::from_slice(bytes)
        .map_err(|error| format!("enrollment is malformed: {error}"))?;
    for repo in &enrollment.repositories {
        if !super::rules::repository_name(repo) || repo.contains("..") {
            return Err(format!(
                "enrollment repository {repo:?} must be a valid owner/name"
            ));
        }
    }
    for actor in &enrollment.actors {
        if actor.is_empty()
            || actor.len() > kiln_impl_core::MAX_ACTOR_BYTES
            || actor
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(format!("enrollment actor {actor:?} is invalid"));
        }
    }
    Ok(enrollment)
}

/// Pure build-time validation of `fleet.json` together with optional
/// `inventory.json` and `enrollment.json` payloads. Performs zero I/O.
///
/// # Errors
/// Returns the first parse or schema-validation diagnostic.
pub fn validate_config_bundle(
    config_bytes: &[u8],
    inventory_json: Option<&str>,
    enrollment_bytes: Option<&[u8]>,
    should_skip_path_existence: bool,
) -> Result<ConfigCheckReport, String> {
    let config = super::FleetConfig::from_json(config_bytes)?;
    let inventory_machines = match inventory_json {
        Some(text) => Some(
            kiln_adapter_herdr::HerdrInventory::from_json(text)?
                .machines
                .len(),
        ),
        None => None,
    };
    let (enrollment_repositories, enrollment_actors) = match enrollment_bytes {
        Some(bytes) => {
            let enrollment = validate_enrollment_json(bytes)?;
            (
                Some(enrollment.repositories.len()),
                Some(enrollment.actors.len()),
            )
        }
        None => (None, None),
    };
    Ok(ConfigCheckReport {
        ok: true,
        valid: true,
        schema: config.schema.clone(),
        machine: config.machine.clone(),
        listen: config.listen.clone(),
        dispatch: config.dispatch.enabled,
        swarm: config.active_swarm().is_some(),
        linear_mirror: config.active_linear_mirror().is_some(),
        slurm_enabled: config.active_slurm().is_some(),
        peers: config.peers.len(),
        cairn_roots: config.cairn_roots.len(),
        user_hc_connections: config.user_hc_connections.len(),
        merge_train_hooks: config.merge_train_hooks.len(),
        herdr_core_version: config.herdr_core.as_ref().map(|core| core.version.clone()),
        inventory_machines,
        enrollment_repositories,
        enrollment_actors,
        skip_path_existence: should_skip_path_existence,
    })
}

/// Thin filesystem shell for `kiln-fleet check-config`.
///
/// # Errors
/// Returns a bounded diagnostic if any explicitly provided file cannot be read
/// or fails schema validation.
pub fn check_config_files(
    config_path: &std::path::Path,
    inventory_path: Option<&std::path::Path>,
    enrollment_path: Option<&std::path::Path>,
    should_skip_path_existence: bool,
) -> Result<ConfigCheckReport, String> {
    let config_bytes = read_bounded(config_path, super::MAX_CONFIG_BYTES)?;
    let inventory_text = match inventory_path {
        Some(path) => {
            let bytes = read_bounded(path, crate::dispatch::MAX_INVENTORY_BYTES)?;
            let text = String::from_utf8(bytes)
                .map_err(|error| format!("{} is not valid UTF-8: {error}", path.display()))?;
            Some(text)
        }
        None => None,
    };
    let enrollment_bytes = match enrollment_path {
        Some(path) => Some(read_bounded(path, crate::store::MAX_ENROLLMENT_BYTES)?),
        None => None,
    };
    let report = validate_config_bundle(
        &config_bytes,
        inventory_text.as_deref(),
        enrollment_bytes.as_deref(),
        should_skip_path_existence,
    )?;
    if !should_skip_path_existence {
        let config = super::FleetConfig::from_json(&config_bytes)?;
        if let Some(capture) = &config.capture {
            for repository in capture.repositories.keys() {
                let _ = capture.load_repo_verification_profile(repository)?;
            }
        }
    }
    Ok(report)
}

/// Read at most `maximum` bytes from one file; a larger file is refused.
///
/// # Errors
/// Returns a diagnostic for an unreadable or oversized file.
pub fn read_bounded(path: &std::path::Path, maximum: u64) -> Result<Vec<u8>, String> {
    let max_usize = usize::try_from(maximum)
        .map_err(|_| format!("{} maximum exceeds host address space", path.display()))?;
    let file = std::fs::File::open(path)
        .map_err(|error| format!("{} cannot be read: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(maximum.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{} cannot be read: {error}", path.display()))?;
    if bytes.len() > max_usize {
        return Err(format!("{} exceeds {maximum} bytes", path.display()));
    }
    Ok(bytes)
}
