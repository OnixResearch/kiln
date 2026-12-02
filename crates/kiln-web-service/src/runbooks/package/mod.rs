//! Bounded, symlink-refusing on-disk BLAKE3 verifier for Lattice workflow-template bundles.

mod digest;
mod grammar;
mod locate;
mod scan;
#[cfg(test)]
mod tests;
mod tokens;

pub const MAX_BUNDLE_FILE_BYTES: usize = 1_048_576;
pub const MAX_BUNDLE_BYTES: usize = 4_194_304;
pub const MAX_BUNDLE_FILES: usize = 64;
const MAX_WALK_DEPTH: usize = 8;
const MAX_NICKEL_DEPTH: usize = 64;
const MANIFEST_FILE_NAME: &str = "manifest.ncl";
const HTTP_NOT_FOUND: u16 = 404;
const HTTP_CONFLICT: u16 = 409;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BundleVerifyError {
    Missing(String),
    Drift(String),
}

impl BundleVerifyError {
    #[must_use]
    pub fn status_and_code(&self) -> (u16, &'static str) {
        match self {
            Self::Missing(_) => (HTTP_NOT_FOUND, "runbook_bundle_missing"),
            Self::Drift(_) => (HTTP_CONFLICT, "runbook_bundle_drift"),
        }
    }

    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Missing(msg) | Self::Drift(msg) => msg,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedBundle {
    pub bundle_id: String,
    pub bundle_identity: String,
    pub manifest_identity: String,
    pub file_identities: std::collections::BTreeMap<String, String>,
}

pub fn verify_registry_bundles(
    runbooks_dir: &std::path::Path,
    registry: &super::spec::RunbookRegistry,
) -> Result<(), String> {
    for runbook in &registry.runbooks {
        verify_runbook_bundle(runbooks_dir, runbook).map_err(|err| {
            format!(
                "runbook {} bundle verification failed: {}",
                runbook.id,
                err.message()
            )
        })?;
    }
    Ok(())
}

pub fn verify_runbook_bundle(
    runbooks_dir: &std::path::Path,
    runbook: &super::spec::RunbookDefinition,
) -> Result<VerifiedBundle, BundleVerifyError> {
    let bundle_id = runbook
        .lattice
        .bundle_id
        .as_deref()
        .unwrap_or(runbook.id.as_str());
    if !super::policy::syntax::valid_runbook_id(bundle_id) {
        return Err(BundleVerifyError::Drift("runbook bundle_id invalid".into()));
    }
    verify_bundle_at(runbooks_dir, bundle_id, &runbook.lattice.bundle_identity)
}

pub fn verify_bundle_at(
    runbooks_dir: &std::path::Path,
    bundle_id: &str,
    expected_bundle_identity: &str,
) -> Result<VerifiedBundle, BundleVerifyError> {
    if !super::policy::syntax::valid_runbook_id(bundle_id)
        || !super::policy::syntax::is_hex64(expected_bundle_identity)
    {
        return Err(BundleVerifyError::Drift(
            "bundle identifier or expected identity invalid".into(),
        ));
    }

    let (bundle_fd, bundle_path) = locate::open_bundle_directory(runbooks_dir, bundle_id)?;
    let captured = scan::walk_bundle_dir(bundle_fd, bundle_path)?;
    let (manifest_bytes, manifest) = digest::parse_manifest(&captured, bundle_id)?;
    let declared = digest::collect_declared_pins(&manifest)?;
    let file_identities = digest::verify_captured_files(&captured, &declared)?;
    let manifest_identity = blake3::hash(manifest_bytes).to_hex().to_string();
    let computed_bundle_identity =
        digest::compute_bundle_identity(&manifest_identity, &file_identities);

    if computed_bundle_identity != expected_bundle_identity {
        return Err(BundleVerifyError::Drift(format!(
            "bundle identity drift: expected {expected_bundle_identity}, observed {computed_bundle_identity}"
        )));
    }

    Ok(VerifiedBundle {
        bundle_id: bundle_id.to_owned(),
        bundle_identity: computed_bundle_identity,
        manifest_identity,
        file_identities,
    })
}
