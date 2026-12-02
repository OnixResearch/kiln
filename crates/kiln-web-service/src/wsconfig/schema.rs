pub(super) const OPTION_FLAGS: [&str; 24] = [
    "--access",
    "--automation",
    "--cobs",
    "--sources",
    "--reviews",
    "--cache",
    "--workers",
    "--inventory",
    "--implementation-work",
    "--campaign-controls",
    "--dispatch-recovery",
    "--native-runtime-evidence",
    "--execution-artifacts",
    "--delivery-observations",
    "--artifact-previews",
    "--preview-observations",
    "--work",
    "--code-review",
    "--fleet",
    "--runbooks",
    "--runbooks-dir",
    "--lattice-authoring",
    "--lattice-drafts",
    "--cairn-authoring",
];

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct WorkspaceConfigFile {
    pub(super) schema: Option<String>,
    pub(super) profile: Option<String>,
    pub(super) access: Option<String>,
    pub(super) sources: Option<String>,
    pub(super) fleet: Option<String>,
    pub(super) ci: Option<CiSection>,
    pub(super) review: Option<ReviewSection>,
    pub(super) cairn: Option<CairnSection>,
    pub(super) observations: Option<ObservationsSection>,
    pub(super) repository_roots: Option<Vec<String>>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct CiSection {
    pub(super) automation: Option<String>,
    pub(super) workers: Option<String>,
    pub(super) cache: Option<String>,
    pub(super) runbooks: Option<String>,
    pub(super) runbooks_dir: Option<String>,
    pub(super) execution_artifacts: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct ReviewSection {
    pub(super) reviews: Option<String>,
    pub(super) code_review: Option<String>,
    pub(super) work: Option<String>,
    pub(super) cobs: Option<String>,
    pub(super) artifact_previews: Option<String>,
    pub(super) preview_observations: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct CairnSection {
    pub(super) authoring: Option<String>,
    pub(super) lattice_authoring: Option<String>,
    pub(super) lattice_drafts: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct ObservationsSection {
    pub(super) inventory: Option<String>,
    pub(super) implementation_work: Option<String>,
    pub(super) campaign_controls: Option<String>,
    pub(super) dispatch_recovery: Option<String>,
    pub(super) native_runtime_evidence: Option<String>,
    pub(super) delivery_observations: Option<String>,
}

pub(super) fn validate_path_str(raw: &str, label: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if raw.len() > super::MAX_PATH_BYTES {
        return Err(format!("{label} exceeds {} bytes", super::MAX_PATH_BYTES));
    }
    if raw.chars().any(char::is_control) {
        return Err(format!("{label} must not contain control characters"));
    }
    Ok(())
}

pub(super) fn option_slot<'a>(
    options: &'a mut crate::server::Options,
    flag: &str,
) -> Option<&'a mut Option<std::path::PathBuf>> {
    match flag {
        "--access" => Some(&mut options.access),
        "--automation" => Some(&mut options.automation),
        "--cobs" => Some(&mut options.cobs),
        "--sources" => Some(&mut options.sources),
        "--reviews" => Some(&mut options.reviews),
        "--cache" => Some(&mut options.cache),
        "--workers" => Some(&mut options.workers),
        "--inventory" => Some(&mut options.inventory),
        "--implementation-work" => Some(&mut options.implementation_work),
        "--campaign-controls" => Some(&mut options.campaign_controls),
        "--dispatch-recovery" => Some(&mut options.dispatch_recovery),
        "--native-runtime-evidence" => Some(&mut options.native_runtime_evidence),
        "--execution-artifacts" => Some(&mut options.execution_artifacts),
        "--delivery-observations" => Some(&mut options.delivery_observations),
        "--artifact-previews" => Some(&mut options.artifact_previews),
        "--preview-observations" => Some(&mut options.preview_observations),
        "--work" => Some(&mut options.work),
        "--code-review" => Some(&mut options.code_review),
        "--fleet" => Some(&mut options.fleet),
        "--runbooks" => Some(&mut options.runbooks),
        "--runbooks-dir" => Some(&mut options.runbooks_dir),
        "--lattice-authoring" => Some(&mut options.lattice_authoring),
        "--lattice-drafts" => Some(&mut options.lattice_drafts),
        "--cairn-authoring" => Some(&mut options.cairn_authoring),
        _ => None,
    }
}
