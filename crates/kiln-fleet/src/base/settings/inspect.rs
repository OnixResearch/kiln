use std::io::Read;

/// Maximum JSON nesting depth accepted for exported Nickel fleet configs.
pub const MAX_CONFIG_JSON_DEPTH: usize = 32;
/// Maximum bounded diagnostic entries surfaced for one config validation pass.
pub const MAX_CONFIG_DIAGNOSTICS: usize = 32;

/// Bounded JSON nesting-depth and size pre-validator before deserializing
/// exported Nickel configuration documents.
///
/// Fails closed when payload size exceeds `MAX_CONFIG_BYTES` or nesting depth
/// exceeds `MAX_CONFIG_JSON_DEPTH` (guarding against pathological recursive inputs).
///
/// # Errors
/// Returns a bounded diagnostic if the payload exceeds size or nesting bounds.
// r[impl kiln.eco.fleet.nickel_eval.bounded_diag]
pub fn admit_bounded_config_json(bytes: &[u8]) -> Result<(), String> {
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > super::MAX_CONFIG_BYTES {
        return Err(format!(
            "config JSON ({} bytes) exceeds MAX_CONFIG_BYTES ({})",
            bytes.len(),
            super::MAX_CONFIG_BYTES
        ));
    }
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth = depth.saturating_add(1);
                if depth > MAX_CONFIG_JSON_DEPTH {
                    return Err(format!(
                        "config JSON nesting depth exceeds MAX_CONFIG_JSON_DEPTH ({MAX_CONFIG_JSON_DEPTH})"
                    ));
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    Ok(())
}

/// Build a deterministic `nickel-export-core` export manifest binding one
/// Nickel source file (`source_path`, `source_bytes`) and its exported JSON
/// fixture (`output_path`, `output_bytes`) to exact BLAKE3 digests.
///
/// # Errors
/// Returns a diagnostic if `nickel-export-core` refuses the request, secret
/// material is detected, or manifest construction fails.
// r[impl kiln.eco.fleet.nickel_export]
pub fn build_fleet_export_manifest(
    source_path: &str,
    source_bytes: &[u8],
    output_path: &str,
    output_bytes: &[u8],
    evaluator_version: &str,
) -> Result<nickel_export_core::VerifiedManifest, String> {
    admit_bounded_config_json(output_bytes)?;
    let _shell_exit_code = nickel_export::FAILURE_EXIT_CODE;
    let request = nickel_export_core::ExportRequest {
        schema: nickel_export_core::REQUEST_SCHEMA.to_owned(),
        family_id: "kiln.fleet.v1".to_owned(),
        source: source_path.to_owned(),
        dependencies: Vec::new(),
        import_paths: Vec::new(),
        selector: String::new(),
        contract: "config/fleet.ncl".to_owned(),
        format: nickel_export_core::ExportFormat::Json,
        destination: output_path.to_owned(),
        allow_secret_material: false,
    };
    let evaluator = nickel_export_core::EvaluatorDescriptor {
        identity: "nickel-export-kiln".to_owned(),
        artifact_identity: nickel_export_core::blake3_identity(evaluator_version.as_bytes()),
        closure_identity: String::new(),
        plan_identity: nickel_export_core::blake3_identity(source_path.as_bytes()),
        version: evaluator_version.to_owned(),
        options: vec!["--format=json".to_owned()],
        import_path_policy: nickel_export_core::ImportPathPolicy::DeclaredOnly,
    };
    let observation = nickel_export_core::EvaluationObservation {
        request: &request,
        source: nickel_export_core::ArtifactMaterial {
            path: source_path,
            bytes: source_bytes,
        },
        dependencies: Vec::new(),
        output: nickel_export_core::ArtifactMaterial {
            path: output_path,
            bytes: output_bytes,
        },
        evaluator: &evaluator,
        observed_dependencies: Vec::new(),
        diagnostics: Vec::new(),
    };
    let receipt = nickel_export_core::build_receipt(&observation)
        .map_err(|err| format!("nickel-export receipt refused: {err:?}"))?;
    nickel_export_core::build_manifest(&[receipt])
        .map_err(|err| format!("nickel-export manifest refused: {err:?}"))
}

/// Verify that a checked-in `nickel-export-core` manifest is internally
/// authentic AND matches the freshly derived manifest for current source/output
/// bytes, failing closed on stale or hand-edited exported fixtures.
///
/// # Errors
/// Returns a diagnostic if manifest integrity or freshness verification fails.
// r[impl kiln.eco.fleet.nickel_export]
// r[impl kiln.eco.fleet.nickel_export.stale_fixture]
pub fn verify_fleet_export_freshness(
    checked_in: nickel_export_core::ExportManifest,
    source_path: &str,
    source_bytes: &[u8],
    output_path: &str,
    output_bytes: &[u8],
    evaluator_version: &str,
) -> Result<(), String> {
    let expected = nickel_export_core::verify_manifest_integrity(checked_in)
        .map_err(|err| format!("nickel-export manifest integrity failed: {err:?}"))?;
    let actual = build_fleet_export_manifest(
        source_path,
        source_bytes,
        output_path,
        output_bytes,
        evaluator_version,
    )?;
    nickel_export_core::verify_manifest_fresh(&expected, &actual)
        .map_err(|err| format!("nickel-export fixture stale or drifted: {err:?}"))
}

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
    admit_bounded_config_json(config_bytes)?;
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
